// The N-API surface of rust/crates/acpira-mobile-ohos (src/napi.rs), kept by hand in step with it; the library is
// `libacpira_mobile_ohos.so` from apps/harmony/scripts/build-net.sh, loaded at run time by ets/remote/Net.ets. Every
// failure rejects (or throws) an Error whose message is `Kind` or `Kind: detail` (src/bridge.rs): link failures are
// Offline / Revoked / Incompatible / Behind / Engine / Other, pairing failures Closed / Expired / Used / Wrong /
// InvalidLink / Unreachable / Impostor / Other, node failures BadKey / Other, the recognizer's Voice.

/** Who to dial: a computer's EndpointId and where it was last seen (`ip:port` hints; the handshake proves the id) */
export interface Computer {
  id: string;
  relay?: string;
  addrs: string[];
  /** The computer's own relays that ask for a token, as a pairing or an `addresses` event gave them */
  relayTokens?: RelayToken[];
}

/** An own relay of a computer and the token it asks for */
export interface RelayToken {
  url: string;
  token: string;
}

/** A computer with its name: what a pairing link names, and what a pairing answers */
export interface NamedComputer {
  id: string;
  name: string;
  relay?: string;
  addrs: string[];
  /** The computer's own relays that ask for a token (a pairing's answer only), kept with the computer */
  relayTokens: RelayToken[];
}

/** The gateway's greeting on a new link */
export interface Greeting {
  name: string;
  version: string;
  protocolVersion: number;
}

/** `envelope` (line), `addresses` (relay, relayTokens, addrs) or `denied` (what) */
export interface LinkEvent {
  kind: string;
  line?: string;
  relay?: string;
  addrs?: string[];
  what?: string;
  relayTokens?: RelayToken[];
}

/** The last failed dial to a computer, for a failure page that says where it stopped */
export interface DialReport {
  /** `dial` (the computer never answered) or `greeting` (it answered; its gateway closed, stayed silent or refused) */
  step: string;
  /** What the connection said, in its own words (English) */
  detail: string;
  /** Whether this device's home relay was connected when the dial failed; absent with relays off */
  relayConnected?: boolean;
  tookMs: number;
  /** The computer's Acpira and protocol versions, when its gateway greeted */
  version?: string;
  protocol?: number;
}

/** `n0`, `custom` (urls, token) or `off` */
export interface Relays {
  mode: string;
  urls?: string[];
  token?: string;
}

/** A link to a paired computer's engine */
export interface Link {
  welcome(): Greeting;
  /** One envelope line, or several separated by newlines */
  send(line: string): Promise<void>;
  /** null once closed from this side; rejects with how it ended otherwise (and on every call after) */
  recv(): Promise<LinkEvent | null>;
  fetchBlob(sessionId: string, name: string, withinMs: number): Promise<Uint8Array>;
  /** Resumes after what the file at `path` holds; resolves the blob's size */
  fetchBlobTo(sessionId: string, name: string, path: string, idleMs: number): Promise<number>;
  /** Round trip in ms; rejects `Offline` past the deadline */
  ping(withinMs: number): Promise<number>;
  /** `lan` / `tailscale` / `direct` / `relay`, null before one is selected */
  path(): string | null;
  /** The next change of path; null once the link ended */
  nextPath(): Promise<string | null>;
  close(): void;
}

/** The device's endpoint; closing it ends every link on it */
export interface Node {
  id(): string;
  relayConnected(): boolean;
  networkChanged(): void;
  /** kind: `phone` / `tablet` / `computer` */
  pairLink(link: string, name: string, kind: string, version: string, withinMs: number): Promise<NamedComputer>;
  pairCode(computer: Computer, code: string, name: string, kind: string, version: string, withinMs: number): Promise<NamedComputer>;
  connect(computer: Computer, protocolVersion: number, withinMs: number): Promise<Link>;
  /** How the last dial to this computer failed; null once a dial opened a link, or before any failed */
  dialReport(computerId: string): DialReport | null;
  close(): Promise<void>;
}

/** A language pack of the offline recognizer (rust/crates/acpira-voice) */
export interface VoicePack {
  id: string;
  /** The languages it is chosen for, as two-letter codes */
  langs: string[];
  /** Languages it hears in between without being asked */
  also: string[];
  /** What a first download fetches */
  bytes: number;
  installed: boolean;
}

/** One file a pack still needs */
export interface VoiceFile {
  name: string;
  bytes: number;
  /** Where it can be fetched, the first source first */
  urls: string[];
}

export interface VoiceOptions {
  pack: string;
  /** One of the pack's languages */
  lang: string;
  /** Chinese comes out in Simplified characters */
  simplified: boolean;
  /** The microphone's sample rate */
  rate: number;
  /** Names and terms to lean towards */
  words: string[];
}

/** `text` (everything said so far), `done` (after `stop`) or `failed` (why, in `text`) */
export interface VoiceHeard {
  kind: string;
  text: string;
}

/** One recording becoming text */
export interface VoiceTake {
  /** 16-bit little-endian mono samples at the take's rate; copied before this returns */
  push(pcm: Uint8Array): void;
  /** No more audio: the last words follow, then `done` */
  stop(): void;
  /** Ends without another word */
  cancel(): void;
  /** What was heard next; null once the take is over */
  next(): Promise<VoiceHeard | null>;
}

/** The packs in one folder of the app */
export interface VoicePacks {
  list(): VoicePack[];
  missing(id: string): VoiceFile[];
  /** Checks the download at `path` and unpacks it into the folder; the download is gone afterwards either way */
  accept(name: string, path: string): Promise<void>;
  remove(id: string): void;
  listen(options: VoiceOptions): VoiceTake;
}

/** The module's default export */
export interface Module {
  /** A fresh identity key, hex */
  generateKey(): string;
  protocolVersion(): number;
  /** Throws `InvalidLink` */
  decodeLink(link: string): NamedComputer;
  startNode(secret: string, relays: Relays): Promise<Node>;
  /**
   * The text of the first QR code in a greyscale frame (a camera's Y plane, `stride` bytes per row), or null; read off
   * the ArkTS thread, the frame copied before this returns
   */
  decodeQr(grey: Uint8Array, width: number, height: number, stride: number): Promise<string | null>;
  voicePacks(dir: string): VoicePacks;
}
