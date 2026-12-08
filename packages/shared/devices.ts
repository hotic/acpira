// Paired devices and the settings page's remote access, mirrored by acpira_shared::devices. A device (a phone, another
// computer) reaches the engine through the gateway running inside it; the engine turns it on and relays its control
// socket's reports

export type DeviceKind = 'phone' | 'tablet' | 'computer';

/** The kind of path a device's connection uses right now */
export type PathKind = 'lan' | 'tailscale' | 'direct' | 'relay';

/** Where traffic goes when no direct path works. `n0`: n0's public relays (development and hobby use only); `custom`:
 * own relays, each with the token in `tokens` under its address (else the shared `token`), n0's standing in while they
 * are down unless `fallback` is false; `off`: LAN, Tailscale and punched holes only */
export type Relays =
  | { mode: 'n0' }
  | { mode: 'custom'; urls: string[]; token?: string; tokens?: Record<string, string>; fallback?: boolean }
  | { mode: 'off' };

export interface DeviceInfo {
  /** Its EndpointId (the key the TLS handshake proves) */
  id: string;
  name: string;
  kind: DeviceKind;
  /** Unix milliseconds */
  pairedAt: number;
  version: string;
  lastSeen?: number;
}

export interface DeviceStatus extends DeviceInfo {
  online: boolean;
  path?: PathKind;
}

/** An open pairing window: the `acpira://pair/…` link and its QR code, one string per row (`1` a dark module, no
 * quiet zone) */
export interface PairingStatus {
  link: string;
  /** The 6 digits a device on the same network types instead of scanning */
  code: string;
  expiresInMs: number;
  qr: string[];
}

/** Public-safe view of a relay node contributed by a plugin (`relays/set`, token omitted) */
export interface PluginRelayView {
  plugin: string;
  pluginName?: string;
  url: string;
  label?: string;
  hasToken?: boolean;
}

/** The gateway's own report, while it answers */
export interface GatewayStatus {
  id: string;
  /** The name devices see */
  name: string;
  version: string;
  relays: Relays;
  /** Live relays contributed by plugins (`relays/set`), kept in memory only */
  pluginRelays?: PluginRelayView[];
  /** Its home relay right now */
  relay?: string;
  relayConnected: boolean;
  devices: DeviceStatus[];
  pairing?: PairingStatus;
  /** Keeping the computer awake was asked for and could not be had: why */
  awakeError?: string;
  /** Windows Firewall turns away devices on this computer's network: only the relay reaches it until `allowLan` */
  lanBlocked?: boolean;
}

export interface RemoteAccessView {
  /** Remote access can be turned on here; `unavailable` says why not (`component`: this build has no gateway binary;
   * `service`: no login service to run it from, such as a Linux user manager that ends with an SSH session;
   * `platform`: a system the gateway does not run on) */
  available: boolean;
  unavailable?: 'platform' | 'component' | 'service';
  /** The switch: the gateway starts at login */
  enabled: boolean;
  /** An install, uninstall or restart is under way */
  busy?: boolean;
  gateway?: GatewayStatus;
  keepAwake?: boolean;
  /** The last op's failure, until the next op */
  error?: string;
}

/** What the settings page asks (WebviewMsg `remoteAccessOp`); every op answers with a `remoteAccess` push */
export type RemoteAccessOp =
  | { op: 'enable' }
  // Paired devices are kept for the next time
  | { op: 'disable' }
  // A fresh code: the previous one stops working
  | { op: 'pair' }
  | { op: 'cancelPair' }
  // The device's connection drops at once
  | { op: 'revoke'; id: string }
  | { op: 'rename'; id: string; name: string }
  // Restarts the gateway: connected devices reconnect
  | { op: 'setRelays'; relays: Relays }
  | { op: 'setKeepAwake'; on: boolean }
  // This computer's name as devices see it; blank goes back to the computer's own
  | { op: 'setName'; name: string }
  // Windows Firewall lets devices on this network in (a UAC prompt); the view follows once it is answered
  | { op: 'allowLan' };
