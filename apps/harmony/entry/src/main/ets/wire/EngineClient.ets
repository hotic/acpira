import { webSocket } from '@kit.NetworkKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { util } from '@kit.ArkTS';
import { HostMsg, isWireObject, SIDECAR_PROTOCOL_VERSION, SidecarMsg } from './Wire';
import { Draft, EditTurnRequest, QuestionAnswer } from './Wire';

// One wire to an engine (apps/android sync/EngineClient.kt, apps/ios AcpiraSync/EngineClient.swift): hello first,
// attachView once helloOk lands, actions queued until then and wrapped in webviewMessage. The development engine
// `acpira --ws` (apps/ios/scripts/engine.sh) takes the token in the query and drops a handshake whose Origin is not
// its own loopback port (rust/crates/acpira-host/src/sidecar/ws.rs). The wire's turns are logged under the
// "AcpiraWire" tag (`hilog -T AcpiraWire`).

const DOMAIN = 0xacb1;
const TAG = 'AcpiraWire';

/** Every WebviewMsg this app sends, in one shape: `type` says which fields carry it (protocol.ts WebviewMsg) */
export interface WebviewMsg {
  type: string;
  patches?: boolean;
  listPatches?: boolean;
  /** `ready`: the client applies text suffixes in session patches */
  textAppends?: boolean;
  /** `ready`: session views start at their tail (SessionView.earlier) and `loadEarlier` asks for the part ahead */
  window?: boolean;
  id?: string;
  sessionId?: string;
  text?: string;
  blockId?: string;
  optionId?: string;
  agent?: string;
  cwd?: string;
  chat?: boolean;
  // Session list, settings, prefs (list agent): session actions, the search, exports, settings and category ops
  title?: string;
  pinned?: boolean;
  archived?: boolean;
  unread?: boolean;
  query?: string;
  seq?: number;
  format?: string;
  key?: string;
  value?: Object;
  op?: string;
  name?: string;
  project?: string;
  primary?: string;
  extra?: string[];
  collapsed?: boolean;
  before?: string;
  section?: string;
  fresh?: boolean;
  /** An explicit quota refresh, including providers that never poll */
  manual?: boolean;
  // composer: send / queue / steer, the pickers, the @ search, edits, answers, fork and goal
  attachments?: Draft[];
  steer?: boolean;
  configId?: string;
  requestId?: string;
  edit?: EditTurnRequest;
  answers?: Record<string, QuestionAnswer>;
  skip?: boolean;
  turnIndex?: number;
  action?: string;
  objective?: string;
  retainedAttachments?: number[];
  // Transcript (transcript agent): a saved plan's Build with its execution model
  planId?: string;
  model?: PlanModelPick;
  /** Set on actions the engine runs once per id (STAMPED), so a resend on the next wire changes nothing */
  clientId?: string;
}

/** Actions a paired device stamps with a clientId (protocol.ts WebviewMsg): the engine runs each id once */
const STAMPED: string[] = ['send', 'stop', 'permission', 'answer', 'steerQueued'];
/**
 * Worth sending again on the next wire (apps/android Protocol.kt `replayable`): what the user did to a session. Reads,
 * seq requests and view switches belong to the wire that asked
 */
const REPLAYABLE: string[] = STAMPED.concat(['sendQueued', 'setMode', 'setConfig']);
/** How long before a wire's end a written action may still have been lost with it */
const UNSURE_WINDOW_MS = 45000;
const WRITTEN_KEPT = 64;
/** How long helloOk may take before the wire is closed so pairing can dial afresh (matches Android & iOS) */
export const HELLO_TIMEOUT_MS = 15000;

export function replayable(message: WebviewMsg): boolean {
  return REPLAYABLE.includes(message.type);
}

/** A stamped action written to the wire, and when */
interface Written {
  at: number;
  message: WebviewMsg;
}

/** buildPlan's execution model (protocol.ts `model: { configId, value }`) */
export interface PlanModelPick {
  configId: string;
  value: string;
}

interface ClientInfo {
  name: string;
  version: string;
  capabilities: string[];
}

interface ShellEnv {
  hostLanguage: string;
  projects: boolean;
}

interface HelloEnvelope {
  type: string;
  protocolVersion: number;
  requestId: string;
  client: ClientInfo;
  env: ShellEnv;
  settings: Record<string, Object>;
}

interface InitialEmpty {
  empty: boolean;
}

interface AttachEnvelope {
  type: string;
  viewId: string;
  host: string;
  initial: InitialEmpty;
}

interface MessageEnvelope {
  type: string;
  viewId: string;
  message: WebviewMsg;
}

export interface EngineListener {
  connected: (features: string[]) => void;
  host: (message: HostMsg) => void;
  closed: (reason: string | undefined) => void;
}

/** What a transport tells the client: the wire is up, a frame of envelopes came in, the wire ended */
export interface TransportHandlers {
  opened: () => void;
  frame: (text: string) => void;
  /** reason: undefined for a clean end */
  closed: (reason: string | undefined) => void;
}

/**
 * One wire to an engine carrying text frames of envelopes (apps/android sync/EngineTransport.kt): the development
 * WebSocket below, or a paired computer's link (remote/PairedTransport.ets)
 */
export interface EngineTransport {
  start(handlers: TransportHandlers): void;
  send(text: string): boolean;
  close(): void;
}

/**
 * `acpira --ws` (apps/ios/scripts/engine.sh): the token rides in the query and the engine drops a handshake whose
 * Origin is not its own loopback port
 */
export class WebSocketTransport implements EngineTransport {
  private ws: webSocket.WebSocket = webSocket.createWebSocket();
  private address: string;
  private token: string;

  constructor(address: string, token: string) {
    this.address = address;
    this.token = token;
  }

  start(handlers: TransportHandlers): void {
    this.ws.on('open', () => {
      hilog.info(DOMAIN, TAG, 'open %{public}s', this.address);
      handlers.opened();
    });
    this.ws.on('message', (err: BusinessError, value: string | ArrayBuffer) => {
      if (typeof value === 'string') {
        handlers.frame(value);
      }
    });
    this.ws.on('close', () => {
      hilog.info(DOMAIN, TAG, 'close');
      handlers.closed(undefined);
    });
    this.ws.on('error', (err: BusinessError) => {
      hilog.warn(DOMAIN, TAG, 'error %{public}d %{public}s', err.code, err.message);
      handlers.closed(err.message);
    });
    const origin = `http://${this.address}`;
    const options: webSocket.WebSocketRequestOptions = { header: { 'Origin': origin } };
    this.ws.connect(`ws://${this.address}/ws?token=${this.token}`, options, (err: BusinessError) => {
      if (err) {
        hilog.warn(DOMAIN, TAG, 'connect failed %{public}d %{public}s', err.code, err.message);
        handlers.closed(err.message);
      }
    });
  }

  send(text: string): boolean {
    try {
      this.ws.send(text);
      return true;
    } catch (e) {
      // A socket already gone: its close event reports the end
      hilog.warn(DOMAIN, TAG, 'send failed %{public}s', `${e}`);
      return false;
    }
  }

  close(): void {
    try {
      this.ws.close();
    } catch (e) {
      hilog.warn(DOMAIN, TAG, 'close failed %{public}s', `${e}`);
    }
  }
}

/** Coordinates pull-to-refresh `resyncSessions` waiters with a bounded timeout. */
export class ResyncWaiters {
  private waiters: ((ok: boolean) => void)[] = [];

  wait(withinMs: number): Promise<boolean> {
    return new Promise<boolean>((resolve: (ok: boolean) => void) => {
      let settled = false;
      const done = (ok: boolean): void => {
        if (settled) {
          return;
        }
        settled = true;
        clearTimeout(timer);
        const idx = this.waiters.indexOf(done);
        if (idx >= 0) {
          this.waiters.splice(idx, 1);
        }
        resolve(ok);
      };
      const timer = setTimeout(() => done(false), withinMs);
      this.waiters.push(done);
    });
  }

  settle(ok: boolean): void {
    if (this.waiters.length === 0) {
      return;
    }
    const pending = this.waiters.slice();
    this.waiters = [];
    for (const done of pending) {
      done(ok);
    }
  }
}

export class EngineClient {
  private transport: EngineTransport;
  private readonly viewId: string = 'harmony';
  private started: boolean = false;
  private attached: boolean = false;
  private outbox: WebviewMsg[] = [];
  private ended: boolean = false;
  private helloTimer: number | undefined = undefined;
  private readonly helloTimeoutMs: number;
  /** What this wire may not have delivered (`unsent`): stamped actions written lately, and actions posted after its end */
  private written: Written[] = [];
  private late: WebviewMsg[] = [];
  private endedAt: number | undefined = undefined;
  private language: string;
  private listener: EngineListener;

  /** `transport`: a wire other than the development WebSocket to `address` with `token` (a paired computer's link) */
  constructor(address: string, token: string, language: string, listener: EngineListener, transport?: EngineTransport,
    helloTimeoutMs: number = HELLO_TIMEOUT_MS) {
    this.transport = transport ?? new WebSocketTransport(address, token);
    this.language = language;
    this.listener = listener;
    this.helloTimeoutMs = helloTimeoutMs;
  }

  start(): void {
    if (this.started) {
      return;
    }
    this.started = true;
    this.transport.start({
      opened: () => {
        if (!this.write(this.hello())) {
          this.end('Failed to send hello');
          this.transport.close();
          return;
        }
        if (this.helloTimeoutMs > 0) {
          this.clearHelloTimer();
          this.helloTimer = setTimeout(() => {
            this.helloTimer = undefined;
            if (!this.attached && !this.ended) {
              hilog.warn(DOMAIN, TAG, 'helloOk timed out after %{public}d ms', this.helloTimeoutMs);
              this.end(`The engine did not answer the hello within ${Math.round(this.helloTimeoutMs / 1000)} s`);
              this.transport.close();
            }
          }, this.helloTimeoutMs);
        }
      },
      frame: (value: string) => {
        // Envelopes end at "\n" alone; JSON leaves U+2028 / U+2029 unescaped inside strings, so never split on them
        for (const line of value.split('\n')) {
          if (line.trim().length === 0) continue;
          try {
            this.receive(line);
          } catch (e) {
            hilog.warn(DOMAIN, TAG, 'Could not dispatch an engine envelope');
          }
        }
      },
      closed: (reason: string | undefined) => this.end(reason)
    });
  }

  /** Queues the capabilities the view supports, sent after attachView. */
  ready(): void {
    this.post({ type: 'ready', patches: true, listPatches: true, window: true, textAppends: true });
  }

  /** Sends an action now, or once the view is attached; an action that drives a session gets its clientId here */
  post(message: WebviewMsg): void {
    if (STAMPED.includes(message.type) && message.clientId === undefined) {
      message.clientId = util.generateRandomUUID();
    }
    if (this.ended) {
      this.late.push(message);
      return;
    }
    if (!this.attached) {
      this.outbox.push(message);
      return;
    }
    if (message.clientId !== undefined) {
      this.written.push({ at: Date.now(), message: message });
      if (this.written.length > WRITTEN_KEPT) {
        this.written.shift();
      }
    }
    const envelope: MessageEnvelope = { type: 'webviewMessage', viewId: this.viewId, message: message };
    this.write(envelope);
  }

  stop(): void {
    this.clearHelloTimer();
    this.markEnded();
    this.transport.close();
  }

  /**
   * Once the wire ended, what it may not have delivered and is worth sending on the next one, oldest first: stamped
   * actions written shortly before the end, actions still queued, actions posted after it (EngineClient.kt `unsent`)
   */
  unsent(): WebviewMsg[] {
    const end = this.endedAt;
    const unsure = end === undefined ? [] :
      this.written.filter((w: Written) => end - w.at <= UNSURE_WINDOW_MS).map((w: Written) => w.message);
    return unsure.concat(this.outbox, this.late).filter((m: WebviewMsg) => replayable(m));
  }

  private hello(): HelloEnvelope {
    return {
      type: 'hello',
      protocolVersion: SIDECAR_PROTOCOL_VERSION,
      requestId: 'hello-1',
      client: { name: 'acpira-harmony', version: '0.1.0', capabilities: [] },
      // projects: the app lists sessions by folder, so the engine never starts a session without one
      env: { hostLanguage: this.language, projects: true },
      settings: {}
    };
  }

  private receive(line: string): void {
    let message: SidecarMsg;
    try {
      message = JSON.parse(line) as SidecarMsg;
    } catch (e) {
      return;
    }
    if (!isWireObject(message)) return;
    switch (message.type) {
      case 'helloOk': {
        hilog.info(DOMAIN, TAG, 'helloOk');
        if (this.attached || this.ended) {
          return;
        }
        this.clearHelloTimer();
        // A phone opens on its list: nothing is selected until a chat is
        const attach: AttachEnvelope = { type: 'attachView', viewId: this.viewId, host: 'sidebar', initial: { empty: true } };
        if (!this.write(attach)) {
          this.end('Failed to send attachView');
          this.transport.close();
          return;
        }
        this.attached = true;
        const queued = this.outbox;
        this.outbox = [];
        for (const m of queued) {
          this.post(m);
        }
        this.listener.connected(Array.isArray(message.features) ? message.features : []);
        break;
      }
      case 'helloReject':
        hilog.warn(DOMAIN, TAG, 'helloReject %{public}s', message.reason ?? '');
        this.end(message.reason ?? 'The engine rejected this app');
        this.transport.close();
        break;
      case 'hostMessage':
        if (message.viewId === this.viewId && isWireObject(message.message) && typeof message.message?.type === 'string') {
          this.listener.host(message.message);
        }
        break;
      default:
        break;
    }
  }

  private write(envelope: HelloEnvelope | AttachEnvelope | MessageEnvelope): boolean {
    return this.transport.send(JSON.stringify(envelope));
  }

  private clearHelloTimer(): void {
    if (this.helloTimer !== undefined) {
      clearTimeout(this.helloTimer);
      this.helloTimer = undefined;
    }
  }

  private end(reason: string | undefined): void {
    this.clearHelloTimer();
    if (this.ended && reason === undefined) {
      return;
    }
    this.markEnded();
    this.listener.closed(reason);
  }

  private markEnded(): void {
    if (!this.ended) {
      this.ended = true;
      this.endedAt = Date.now();
    }
  }
}
