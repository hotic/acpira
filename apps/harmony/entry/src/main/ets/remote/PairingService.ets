import { bundleManager, common } from '@kit.AbilityKit';
import { deviceInfo, systemDateTime } from '@kit.BasicServicesKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { SIDECAR_PROTOCOL_VERSION } from '../wire/Wire';
import { Computer, DialReport, failureDetail, failureKind, Link, net, Node, Relays, RelayToken } from './Net';
import { NearbyBrowser, NetworkState, NetworkWatch } from './Network';
import { ConnectionError, connectionError, PairedTransport } from './PairedTransport';
import { ComputerStore, IdentityStore, NearbyComputer, PairedComputer } from './Stores';

// The phone's side of paired remote access over acpira-mobile (apps/ios AcpiraRemote/RemotePairingService.swift,
// apps/android remote/RemotePairingService.kt): the identity key, the paired computers, the computers nearby, and one
// iroh node shared by every connection. ArkTS runs it all on the UI thread's event loop, so nothing here takes a lock.
//
// Lifecycle: going to the background keeps every connection for BACKGROUND_GRACE_MS, so a glance at another app comes
// back to the same wire; past it the connections end as `Suspended` and the node closes. Coming back after that rebuilds
// the node from the same key. A network change tells iroh at once and probes every live connection, ending the ones
// that neither answer nor bring anything in; a network that drops away entirely ends them only once it stayed away.

const DOMAIN = 0xacb1;
const TAG = 'AcpiraPair';

/** What a connection reports while the device has no network at all */
export const NO_NETWORK = 'no network';
const BACKGROUND_GRACE_MS = 20000;
/** Fast probe deadline when returning within BACKGROUND_GRACE_MS */
const FOREGROUND_PROBE_MS = 1500;
/** Probe deadline after a network switch */
const NETWORK_PROBE_MS = 4000;
/** A network that dropped away entirely may stay away this long before the connections end */
const OFFLINE_GRACE_MS = 10000;
const LAN_PROBE_MS = 3000;
/** The dial deadline once the network moved: the way through the relay takes longer than a LAN answer */
const RELAY_PROBE_MS = 15000;
const PAIR_MS = 20000;
const PATH_WAIT_MS = 1000;

/** Why pairing did not happen: the library's kinds (Closed, Expired, Used, Wrong, InvalidLink, Unreachable, Impostor,
 * Other) plus NoRelay (no answer and no relay to carry the pairing: only the same network joins the two then) */
export class PairingError extends Error {
  /** The bridge's failure kind (`Wrong`, `Expired`, `InvalidLink`, `NoRelay`, `Offline`, `Incompatible`, `Other`, ...) */
  kind: string;

  constructor(kind: string, message: string) {
    super(message);
    this.name = 'PairingError';
    this.kind = kind;
  }
}

function pairingError(e: Object | undefined): PairingError {
  return e instanceof PairingError ? e : new PairingError(failureKind(e), failureDetail(e));
}

/** A paired computer's state as a probe saw it: `online` (with its path), `offline` or `revoked` */
export interface Presence {
  kind: string;
  path?: string;
}

/**
 * Where the last dial to a paired computer stopped (apps/ios AcpiraSync/Pairing.swift ConnectionDiagnosis): the failure
 * page's sentence, and the report its owner can copy and send. It sits beside ConnectionError, which alone decides what
 * is dialed again
 */
export interface ConnectionDiagnosis {
  /**
   * `network` (this device has none), `relay` (no answer and this device reached no relay), `unanswered` (asleep, off,
   * Acpira not running, remote access off), `notReady` (the computer answered, its Acpira closed the link or greeted
   * nobody), `computerOlder` / `appOlder` / `incompatible` (another protocol version: theirs, this app's, not known)
   */
  stop: string;
  /** What the connection said, in its own words (English) */
  detail: string;
  /** Whether this device's relay was connected when the dial failed; undefined when nothing was dialed or relays are off */
  relayConnected?: boolean;
  /** How long the dial ran */
  tookMs?: number;
  /** The computer's Acpira and protocol versions, when its gateway greeted */
  computerVersion?: string;
  computerProtocol?: number;
  /** Epoch milliseconds */
  at: number;
}

/**
 * A failed dial as the failure page tells it: the report says how far it got. A relay that is down only explains an
 * unanswered dial that waited for it (`viaRelay`): a node's relay comes up a moment after the node, and the short LAN
 * probe ends before it
 */
export function diagnose(error: ConnectionError, report: DialReport | undefined, viaRelay: boolean): ConnectionDiagnosis | undefined {
  if (error.kind === 'Revoked' || error.kind === 'Suspended') {
    return undefined;
  }
  if (report === undefined) {
    return { stop: 'unanswered', detail: error.message.length > 0 ? error.message : error.kind.toLowerCase(), at: Date.now() };
  }
  // Absent fields may cross N-API as null
  const theirs: number | undefined = report.protocol ?? undefined;
  const relay: boolean | undefined = report.relayConnected ?? undefined;
  const version: string | undefined = report.version ?? undefined;
  let stop: string;
  if (error.kind === 'Incompatible') {
    stop = theirs === undefined ? 'incompatible' : theirs > SIDECAR_PROTOCOL_VERSION ? 'appOlder' : 'computerOlder';
  } else if (report.step === 'greeting') {
    stop = 'notReady';
  } else {
    stop = viaRelay && relay === false ? 'relay' : 'unanswered';
  }
  return {
    stop: stop, detail: report.detail, relayConnected: relay, tookMs: report.tookMs,
    computerVersion: version !== undefined && version.length > 0 ? version : undefined, computerProtocol: theirs, at: Date.now()
  };
}

/** `acpira://pair/…`, as a scan, a paste or a link opened from outside hands it over */
export function isPairingLink(text: string): boolean {
  return text.trim().toLowerCase().startsWith('acpira://pair');
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

/** Monotonic milliseconds including deep sleep, falling back to wall clock if unavailable */
function monotonicMs(): number {
  try {
    return systemDateTime.getUptime(systemDateTime.TimeType.STARTUP, false);
  } catch (e) {
    return Date.now();
  }
}

export class PairingService {
  private store: ComputerStore;
  private keys: IdentityStore;
  private context: common.Context;
  private relays: Relays;
  private list: PairedComputer[];
  private node: Node | undefined = undefined;
  private starting: Promise<Node> | undefined = undefined;
  /** Rebuild the node on the way back from the background (it was in use before) */
  private rebuild: boolean = false;
  private background: boolean = false;
  /** When the app last went to the background; the close at the end of the grace belongs to that trip only */
  private backgroundSince: number | undefined = undefined;
  private backgroundTimer: number | undefined = undefined;
  /** When the network last dropped away entirely, while it stays away */
  private offlineSince: number | undefined = undefined;
  private live: Set<PairedTransport> = new Set();
  /** Where the last failed `connect` to each computer stopped, dropped by the next one that opens a wire */
  private diagnoses: Map<string, ConnectionDiagnosis> = new Map();
  /** Computers being dialed now: the gateway keeps one connection per device, so a probe must never dial one of them */
  private dialing: Map<string, number> = new Map();
  /** The path each computer was last reached on, for the probe deadline */
  private lastPath: Map<string, string> = new Map();
  private network: NetworkState | undefined = undefined;
  private watch: NetworkWatch | undefined = undefined;
  /** Called whenever the device transitions from offline to having a satisfied network route */
  onNetworkRestored: (() => void) | undefined = undefined;

  constructor(context: common.Context, relays?: Relays) {
    this.context = context;
    this.relays = relays ?? { mode: 'n0' };
    this.store = new ComputerStore(context);
    this.keys = new IdentityStore(this.store);
    this.list = this.store.load();
  }

  /** This build carries the library */
  static available(): boolean {
    return net() !== undefined;
  }

  /** Paired computers, most recently paired first */
  computers(): PairedComputer[] {
    return this.list.slice().sort((a: PairedComputer, b: PairedComputer) => b.pairedAt - a.pairedAt);
  }

  selected(): string | undefined {
    return this.store.selected();
  }

  select(id: string | undefined): void {
    this.store.select(id);
  }

  nearby(changed: (list: NearbyComputer[]) => void): NearbyBrowser {
    return new NearbyBrowser(this.context, changed);
  }

  /** The computer a link names, for the confirmation step before pairing; throws PairingError InvalidLink */
  computerName(link: string): string {
    const m = net();
    if (m === undefined) {
      throw new PairingError('Other', 'no remote access in this build');
    }
    try {
      return m.decodeLink(link.trim()).name;
    } catch (e) {
      throw new PairingError('InvalidLink', '');
    }
  }

  /** Pair through a scanned QR code or a pasted link; throws PairingError */
  async pair(link: string): Promise<PairedComputer> {
    const node = await this.pairingNode();
    try {
      const p = await node.pairLink(link.trim(), deviceName(), deviceKind(), appVersion(), PAIR_MS);
      return this.keep({ id: p.id, name: p.name, relay: p.relay, relayTokens: p.relayTokens, addrs: p.addrs, pairedAt: Date.now() });
    } catch (e) {
      const error = pairingError(e);
      if (error.kind !== 'Unreachable' || this.relays.mode === 'off') {
        throw error;
      }
      // No answer and no relay to carry it: the link names none, or this device never reached its own. Only a LAN path
      // was left
      let named: string | undefined = undefined;
      try {
        named = net()?.decodeLink(link.trim()).relay;
      } catch (err) {
        named = undefined;
      }
      if (named === undefined || !node.relayConnected()) {
        throw new PairingError('NoRelay', '');
      }
      throw error;
    }
  }

  /** Pair with a computer found on this network and the 6-digit code its pairing card shows */
  async pairCode(nearby: NearbyComputer, code: string): Promise<PairedComputer> {
    const node = await this.pairingNode();
    try {
      const at: Computer = { id: nearby.id, addrs: nearby.addrs };
      const p = await node.pairCode(at, code, deviceName(), deviceKind(), appVersion(), PAIR_MS);
      // The addresses the code exchange just reached it on go first: the likeliest to answer the first dial
      const addrs = nearby.addrs.filter((a: string) => p.addrs.includes(a))
        .concat(p.addrs.filter((a: string) => !nearby.addrs.includes(a)));
      return this.keep({ id: p.id, name: p.name, model: nearby.model, relay: p.relay, relayTokens: p.relayTokens, addrs: addrs, pairedAt: Date.now() });
    } catch (e) {
      throw pairingError(e);
    }
  }

  /** Forget a computer on this side (the computer keeps its entry until its owner removes the phone) */
  remove(id: string): void {
    this.list = this.list.filter((c: PairedComputer) => c.id !== id);
    this.saveList();
    for (const t of Array.from(this.live)) {
      if (t.computerId === id) {
        t.close();
      }
    }
  }

  /** Open a wire to the computer's engine; throws ConnectionError */
  async connect(computer: PairedComputer): Promise<PairedTransport> {
    if (this.network?.satisfied === false) {
      this.diagnoses.set(computer.id, { stop: 'network', detail: NO_NETWORK, at: Date.now() });
      throw new ConnectionError('Other', NO_NETWORK);
    }
    let node: Node;
    try {
      node = await this.liveNode();
    } catch (e) {
      this.diagnoses.set(computer.id, { stop: 'unanswered', detail: "this device's node did not start", at: Date.now() });
      throw connectionError(e);
    }
    // The stored entry carries the addresses later links reported; the caller's copy may be older
    const known = this.list.find((c: PairedComputer) => c.id === computer.id) ?? computer;
    const within = this.probeMs(computer.id);
    this.dialing.set(computer.id, (this.dialing.get(computer.id) ?? 0) + 1);
    let link: Link;
    try {
      link = await node.connect(addr(known), SIDECAR_PROTOCOL_VERSION, within);
    } catch (e) {
      // The short LAN deadline was a guess: this Wi-Fi may not be the computer's, so the next dial waits for the relay
      if (within < RELAY_PROBE_MS) {
        this.lastPath.delete(computer.id);
      }
      const failed = connectionError(e);
      const stopped = diagnose(failed, dialReport(node, known.id), within >= RELAY_PROBE_MS);
      if (stopped === undefined) {
        this.diagnoses.delete(computer.id);
      } else {
        this.diagnoses.set(computer.id, stopped);
      }
      throw failed;
    } finally {
      this.dialing.set(computer.id, (this.dialing.get(computer.id) ?? 1) - 1);
    }
    this.diagnoses.delete(computer.id);
    const id = computer.id;
    const transport: PairedTransport = new PairedTransport(link, id, {
      path: (kind: string) => {
        this.lastPath.set(id, kind);
      },
      addresses: (relay: string | undefined, tokens: RelayToken[], addrs: string[]) => this.moved(id, relay, tokens, addrs),
      ended: () => {
        this.live.delete(transport);
      }
    });
    this.live.add(transport);
    if (known.name !== transport.computerName || known.version !== transport.computerVersion) {
      this.list = this.list.map((c: PairedComputer) => c.id === id ? greeted(c, transport.computerName, transport.computerVersion) : c);
      this.saveList();
    }
    return transport;
  }

  /**
   * Where the last `connect` to this computer stopped; undefined once one opened a wire, before any failed, or when
   * the computer removed this phone (that page says it all)
   */
  diagnosis(computer: PairedComputer): ConnectionDiagnosis | undefined {
    return this.diagnoses.get(computer.id);
  }

  /**
   * A live connection answers for its computer; otherwise a link is dialed and greeted within the probe deadline and
   * closed again. The gateway starts no engine for it: that waits for a hello, which a probe never sends. undefined:
   * not known
   */
  async presence(computer: PairedComputer): Promise<Presence | undefined> {
    const wire = Array.from(this.live).find((t: PairedTransport) => t.computerId === computer.id);
    if (wire !== undefined) {
      return wire.path === undefined ? undefined : { kind: 'online', path: wire.path };
    }
    // Its own dial will tell; a probe now would replace that connection on the gateway
    if ((this.dialing.get(computer.id) ?? 0) > 0) {
      return undefined;
    }
    if (this.isOffline()) {
      return { kind: 'offline' };
    }
    let node: Node;
    try {
      node = await this.liveNode();
    } catch (e) {
      return undefined;
    }
    // Re-check live/dialing after liveNode() in case a wire or dial started while the node was coming up
    const wireAfter = Array.from(this.live).find((t: PairedTransport) => t.computerId === computer.id);
    if (wireAfter !== undefined) {
      return wireAfter.path === undefined ? undefined : { kind: 'online', path: wireAfter.path };
    }
    if ((this.dialing.get(computer.id) ?? 0) > 0) {
      return undefined;
    }
    if (this.isOffline()) {
      return { kind: 'offline' };
    }
    const known = this.list.find((c: PairedComputer) => c.id === computer.id) ?? computer;
    try {
      const link = await node.connect(addr(known), SIDECAR_PROTOCOL_VERSION, this.probeMs(computer.id));
      try {
        if ((this.dialing.get(computer.id) ?? 0) > 0 ||
          Array.from(this.live).some((t: PairedTransport) => t.computerId === computer.id)) {
          return undefined;
        }
        // iroh names the selected path right after the handshake
        let path = link.path();
        if (path === null) {
          path = await Promise.race([link.nextPath(), sleep(PATH_WAIT_MS).then((): null => null)]);
        }
        const kind = path ?? this.lastPath.get(computer.id) ?? 'relay';
        this.lastPath.set(computer.id, kind);
        return { kind: 'online', path: kind };
      } finally {
        link.close();
      }
    } catch (e) {
      const error = connectionError(e);
      if (error.kind === 'Offline') {
        return { kind: 'offline' };
      }
      return error.kind === 'Revoked' ? { kind: 'revoked' } : undefined;
    }
  }

  /** After the grace, unless the app came back meanwhile, every connection ends and the node closes */
  enterBackground(): void {
    this.background = true;
    const since = monotonicMs();
    this.backgroundSince = since;
    if (this.backgroundTimer !== undefined) {
      clearTimeout(this.backgroundTimer);
    }
    this.backgroundTimer = setTimeout(() => {
      if (this.background && this.backgroundSince === since) {
        this.dropNode(true);
      }
    }, BACKGROUND_GRACE_MS);
  }

  /**
   * Within BACKGROUND_GRACE_MS the node and its connections stay up: iroh hears the network may have moved and every
   * connection gets a fast probe (FOREGROUND_PROBE_MS), recycling the stale node on failure. Past the grace (or when
   * the node is gone), a fresh node from the same key starts without blocking on the old endpoint's close
   */
  enterForeground(): void {
    this.background = false;
    if (this.backgroundTimer !== undefined) {
      clearTimeout(this.backgroundTimer);
      this.backgroundTimer = undefined;
    }
    const since = this.backgroundSince;
    this.backgroundSince = undefined;
    // Never left: the window shows on launch too, while the first dial may be starting the node
    if (since === undefined) {
      return;
    }
    const n = this.node;
    if (n !== undefined && monotonicMs() - since < BACKGROUND_GRACE_MS) {
      n.networkChanged();
      this.probeLive(FOREGROUND_PROBE_MS, n);
      return;
    }
    // Preserve the LAN hint when still on a local network (Wi-Fi / Ethernet); drop it otherwise so the next dial
    // waits for the relay rather than the short LAN guess
    if (this.network?.local !== true) {
      for (const id of Array.from(this.lastPath.keys())) {
        if (this.lastPath.get(id) === 'lan') {
          this.lastPath.delete(id);
        }
      }
    }
    const wanted = this.rebuild || n !== undefined;
    this.dropNode(false);
    if (wanted) {
      this.liveNode().catch(() => {});
    }
  }

  /** Tears down the current node immediately so the next dial starts on a fresh endpoint */
  resetNode(): void {
    this.dropNode(false, new ConnectionError('Offline', ''));
  }

  /** The app stopped following paired computers (an engine by address took over): every connection and the node end */
  close(): void {
    this.onNetworkRestored = undefined;
    this.dropNode(false);
    this.watch?.stop();
    this.watch = undefined;
  }

  private isOffline(): boolean {
    return this.network?.satisfied === false;
  }

  /**
   * The deadline a connect or a probe gets: an answer on the LAN comes within milliseconds, so 3 s without one means
   * gone; anything else may be a relay or a punched hole still settling
   */
  private probeMs(id: string): number {
    return this.lastPath.get(id) === 'lan' && this.network?.local !== false ? LAN_PROBE_MS : RELAY_PROBE_MS;
  }

  private dropNode(rebuildLater: boolean, reason: ConnectionError = new ConnectionError('Suspended', '')): void {
    const closing = Array.from(this.live);
    this.live.clear();
    this.starting = undefined;
    const n = this.node;
    if (n !== undefined) {
      this.node = undefined;
      this.rebuild = rebuildLater;
    }
    // Detach and close fire-and-forget before failing wires so foreground return never blocks on dead sockets
    if (n !== undefined) {
      n.close().catch(() => {});
    }
    for (const t of closing) {
      t.fail(reason);
    }
  }

  private async pairingNode(): Promise<Node> {
    try {
      return await this.liveNode();
    } catch (e) {
      throw new PairingError('Other', failureDetail(e));
    }
  }

  private async liveNode(): Promise<Node> {
    if (this.background) {
      throw new ConnectionError('Suspended', '');
    }
    this.watchSystem();
    if (this.node !== undefined) {
      return this.node;
    }
    const m = net();
    if (m === undefined) {
      throw new ConnectionError('Other', 'no remote access in this build');
    }
    let task = this.starting;
    if (task === undefined) {
      task = m.startNode(this.identityKey(), this.relays);
      this.starting = task;
    }
    let n: Node;
    try {
      n = await task;
    } catch (e) {
      if (this.starting === task) {
        this.starting = undefined;
      }
      throw connectionError(e);
    }
    // Sent to the background while it started
    if (this.background) {
      if (this.node !== n) {
        n.close().catch(() => {});
      }
      throw new ConnectionError('Suspended', '');
    }
    // A concurrent caller awaiting the same startup promise already installed this node
    if (this.node === n) {
      return n;
    }
    // Dropped or replaced while it started
    if (this.starting !== task) {
      n.close().catch(() => {});
      throw new ConnectionError('Suspended', '');
    }
    this.starting = undefined;
    this.node = n;
    hilog.info(DOMAIN, TAG, 'node %{public}s', n.id().slice(0, 10));
    return n;
  }

  private identityKey(): string {
    const known = this.keys.load();
    if (known !== undefined && known.length === 64) {
      return known;
    }
    const key = net()?.generateKey() ?? '';
    this.keys.save(key);
    return key;
  }

  private keep(computer: PairedComputer): PairedComputer {
    this.list = this.list.filter((c: PairedComputer) => c.id !== computer.id).concat([computer]);
    this.store.save(this.list);
    return computer;
  }

  private moved(id: string, relay: string | undefined, relayTokens: RelayToken[], addrs: string[]): void {
    // The whole set of tokens each time: a relay the computer dropped leaves with it
    this.list = this.list.map((c: PairedComputer): PairedComputer => c.id !== id ? c : {
      id: c.id, name: c.name, model: c.model, version: c.version, relay: relay ?? c.relay, relayTokens: relayTokens,
      addrs: addrs.length > 0 ? addrs : c.addrs, pairedAt: c.pairedAt
    });
    this.saveList();
  }

  private saveList(): void {
    try {
      this.store.save(this.list);
    } catch (e) {
      hilog.warn(DOMAIN, TAG, 'saving the computers failed: %{public}s', `${e}`);
    }
  }

  /** The default network's changes; started with the first node */
  private watchSystem(): void {
    if (this.watch !== undefined) {
      return;
    }
    this.watch = new NetworkWatch((state: NetworkState) => this.networkChanged(state));
  }

  private networkChanged(state: NetworkState): void {
    const before = this.network;
    this.network = state;
    // The first report is the network as it is, not a change
    if (before === undefined) {
      return;
    }
    this.node?.networkChanged();
    if (!state.satisfied) {
      const since = monotonicMs();
      if (this.offlineSince === undefined) {
        this.offlineSince = since;
      }
      setTimeout(() => this.stayedOffline(since), OFFLINE_GRACE_MS);
      return;
    }
    this.offlineSince = undefined;
    // The LAN a computer was reached on may not be this one: the next dial waits for the relay
    for (const id of Array.from(this.lastPath.keys())) {
      if (this.lastPath.get(id) === 'lan') {
        this.lastPath.delete(id);
      }
    }
    if (!before.satisfied) {
      this.onNetworkRestored?.();
    }
    this.probeLive(NETWORK_PROBE_MS, this.node);
  }

  /** The network dropped away at `since` and has not come back: the connections end, and the screens say so */
  private stayedOffline(since: number): void {
    const at = this.offlineSince;
    if (at === undefined || at > since || this.network?.satisfied !== false) {
      return;
    }
    for (const t of Array.from(this.live)) {
      t.fail(new ConnectionError('Other', NO_NETWORK));
    }
  }

  /**
   * Every connection asked whether it still carries anything within `withinMs`; silent ones end as offline and only
   * recycle `expectedNode` when no healthy wire remains on it
   */
  private async probeLive(withinMs: number, expectedNode?: Node): Promise<void> {
    const wires = Array.from(this.live);
    const probedNode = expectedNode ?? this.node;
    if (wires.length === 0) {
      return;
    }
    const results = await Promise.all(wires.map(async (t: PairedTransport): Promise<PairedTransport | undefined> => {
      const ok = await t.alive(withinMs).catch((): boolean => false);
      return ok ? undefined : t;
    }));
    const toFail: PairedTransport[] = [];
    for (const t of results) {
      if (t !== undefined && this.live.has(t)) {
        this.live.delete(t);
        toFail.push(t);
      }
    }
    if (toFail.length === 0) {
      return;
    }
    if (probedNode !== undefined && this.node === probedNode && this.live.size === 0) {
      this.node = undefined;
      this.starting = undefined;
      probedNode.close().catch(() => {});
    }
    for (const t of toFail) {
      t.fail(new ConnectionError('Offline', ''));
    }
  }
}

function addr(c: PairedComputer): Computer {
  return { id: c.id, relay: c.relay, addrs: c.addrs, relayTokens: c.relayTokens };
}

/** The entry with what the computer's greeting said of itself */
function greeted(c: PairedComputer, name: string, version: string | undefined): PairedComputer {
  return { id: c.id, name: name, model: c.model, version: version, relay: c.relay, relayTokens: c.relayTokens, addrs: c.addrs, pairedAt: c.pairedAt };
}

/** The library's word on the dial that just failed; undefined when it kept none, or was built before it kept any */
function dialReport(node: Node, id: string): DialReport | undefined {
  try {
    return node.dialReport(id) ?? undefined;
  } catch (e) {
    return undefined;
  }
}

/** The name the computer's device list shows: the device's market name, else its model */
function deviceName(): string {
  const market = deviceInfo.marketName;
  return market !== undefined && market.length > 0 ? market : deviceInfo.productModel;
}

function deviceKind(): string {
  return deviceInfo.deviceType === 'tablet' ? 'tablet' : 'phone';
}

function appVersion(): string {
  try {
    return bundleManager.getBundleInfoForSelfSync(bundleManager.BundleFlag.GET_BUNDLE_INFO_DEFAULT).versionName;
  } catch (e) {
    return '0';
  }
}

/** This app's version with its build, as the connection report names it: `2.0.12 (23)` */
export function appVersionAndBuild(): string {
  try {
    const info = bundleManager.getBundleInfoForSelfSync(bundleManager.BundleFlag.GET_BUNDLE_INFO_DEFAULT);
    return `${info.versionName} (${info.versionCode})`;
  } catch (e) {
    return '0 (0)';
  }
}
